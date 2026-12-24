//! 项目面板的 view:主视图/footer/scaffold 进度弹层/删除确认/文档链接段。

use iced_widget::Text;

/// 与 Dozer `ui_text::text` 同义:默认按词断行,词本身超宽时再按字符断
/// (路径、URL 这类无空格长串才不会外溢)。
pub(crate) fn text<'a, Theme, R>(
    content: impl iced_widget::core::text::IntoFragment<'a>,
) -> Text<'a, Theme, R>
where
    Theme: iced_widget::text::Catalog + 'a,
    R: iced_widget::core::text::Renderer,
{
    use iced_widget::core::text::Wrapping;
    Text::new(content).wrapping(Wrapping::WordOrGlyph)
}
use byteui::interaction::icons;
use dozer_model::{MemorySource, ProjectInfo, ReviewAction, ReviewState};
use iced_widget::core::text::LineHeight;
use iced_widget::core::{Border, Color, Element, Length};
use iced_widget::{MouseArea, button, column, container, row};
use std::path::PathBuf;

use crate::adapter::PanelDisplay;
use crate::i18n::{t, t_args};
use crate::{delete, links, rules, scaffold, state::*};

/// 面板头部两颗"＋"按钮(Git 远程仓库 / 项目文档)的 hover 动画
/// 进度,由调用方(`app/view.rs`)从 `App::hover_progress` 取值后传入——本面板
/// 只有 `WorkspaceState`,不挂内核的 hover 动画表。同类型 `f32` 相邻,
/// 用具名字段的结构体传递,避免位置参数顺序传错(见 `CLAUDE.md` 参数结构体
/// 裁决)。
pub struct ProjectPaneHover {
    pub docs_add: f32,
    pub remote_add: f32,
    pub memory_import: f32,
    pub refresh: f32,
}

/// 面板主入口——`project` 为 `None` 时内核不会真正走到这里
/// (`left_panel_area` 对 `PanelKind::Project` 无条件调用本函数,但
/// `App::view()` 顶层只在有聚焦项目时才会渲染到这个分支),这里仍保留一次
/// 防御性判断,风格对齐 Files 试点。这是配对布局里**可收起的 list 侧**
/// (与 `project_preview_pane` 配对,`app.rs` 的 `PanelKind::Project` 分支
/// 里 `app.list_collapsed(PanelKind::Project)` 收起的就是这块;上面这句
/// 旧注释说"单栏不配对"已经不对,大概是配对/收起功能后补的遗留)。
pub fn view<'a, M: 'a>(
    display: &'a impl PanelDisplay<M>,
    ws_state: &'a WorkspaceState,
    project: Option<&'a ProjectInfo>,
    width: Length,
    outer: Border,
    hover: ProjectPaneHover,
    locale: &'a str,
) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer> {
    let Some(p) = project else {
        return container(iced_widget::Space::new())
            .width(width)
            .height(Length::Fill)
            .into();
    };

    let mut content = column![].spacing(12).padding(8).width(Length::Fill);

    // 面板头固定,下面的内容整体纵向滚动(记忆正文/修订可能很长)。
    let head = container(display.panel_head(
        icons::IconKind::Briefcase,
        t("panel.title", "Project", display.locale()),
    ))
    .padding(iced_widget::core::Padding::new(8.0).bottom(0.0));

    let editing = ws_state.name_edit_focused();
    let name_widget: Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> =
        if ws_state.name_editing.is_some() {
            container(byteui::interaction::context_menu::wrap(
                byteui::form::input_text::view(
                    "",
                    ws_state.name_editing.as_deref().unwrap_or(""),
                    false,
                    Some(name_field_id()),
                    false,
                    Some(Message::NameEditSubmit),
                    true,
                    Message::NameEditInput,
                ),
                Some(Message::TextInputMenuOpen(
                    crate::adapter::TextInputTarget {
                        id: name_field_id(),
                        secure: false,
                    },
                )),
            ))
            .padding([8, 12])
            .width(Length::Fill)
            .style(
                move |_t: &iced_widget::Theme| iced_widget::container::Style {
                    background: Some(byteui::theme::color::current().card.into()),
                    border: Border {
                        color: if editing {
                            byteui::theme::color::current().gold
                        } else {
                            byteui::theme::color::current().border
                        },
                        width: 1.5,
                        radius: 8.0.into(),
                    },
                    ..iced_widget::container::Style::default()
                },
            )
            .into()
        } else {
            button(
                text(p.name.clone())
                    .size(byteui::theme::font::title())
                    .color(byteui::theme::color::current().cream),
            )
            .on_press(Message::NameEditStart)
            .style(|_t, _s| iced_widget::button::Style {
                background: None,
                text_color: byteui::theme::color::current().cream,
                ..iced_widget::button::Style::default()
            })
            .into()
        };
    let name_row: Element<'_, M, iced_widget::Theme, iced_renderer::Renderer> =
        name_widget.map(|m| display.wrap(m));
    content = content.push(name_row);

    let description_widget: Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> =
        if let Some(editing) = &ws_state.description_editing {
            let editor: Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> =
                iced_widget::text_editor(editing)
                    .id(description_field_id())
                    .placeholder(t("desc.placeholder", "Project description…", locale))
                    .on_action(Message::DescriptionEditAction)
                    .height(Length::Fixed(96.0))
                    .style(|_t, _s| iced_widget::text_editor::Style {
                        background: byteui::theme::color::current().card.into(),
                        border: Border {
                            color: byteui::theme::color::current().gold,
                            width: 1.5,
                            radius: 8.0.into(),
                        },
                        placeholder: byteui::theme::color::current().dim,
                        value: byteui::theme::color::current().cream,
                        selection: byteui::theme::color::current().gold,
                    })
                    .into();
            byteui::interaction::context_menu::wrap(
                editor,
                Some(Message::TextInputMenuOpen(
                    crate::adapter::TextInputTarget {
                        id: description_field_id(),
                        secure: false,
                    },
                )),
            )
        } else {
            let label = ws_state
                .description
                .clone()
                .unwrap_or_else(|| t("desc.add", "Click to add a project description…", locale));
            let color = if ws_state.description.is_some() {
                byteui::theme::color::current().body
            } else {
                byteui::theme::color::current().dim
            };
            button(text(label).size(byteui::theme::font::body()).color(color))
                .on_press(Message::DescriptionEditStart)
                .padding([10, 12])
                .width(Length::Fill)
                .style(|_t, _s| iced_widget::button::Style {
                    background: Some(byteui::theme::color::current().desc_bg.into()),
                    border: Border {
                        radius: 8.0.into(),
                        ..Default::default()
                    },
                    text_color: byteui::theme::color::current().body,
                    ..iced_widget::button::Style::default()
                })
                .into()
        };
    let description_block: Element<'_, M, iced_widget::Theme, iced_renderer::Renderer> =
        description_widget.map(|m| display.wrap(m));
    content = content.push(description_block);

    let usage_label = ws_state
        .disk_usage_bytes
        .map(|b| {
            t_args(
                "usage.with_size",
                "Project storage ({size} MB)",
                locale,
                &[("size", &(b / 1_000_000).to_string())],
            )
        })
        .unwrap_or_else(|| t("usage.label", "Project storage", locale));
    let usage_row: Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> = row![
        icons::view(
            icons::IconKind::CircleSmall,
            byteui::theme::icon_size::row(),
            byteui::theme::color::current().cream
        ),
        text(usage_label)
            .size(byteui::theme::font::label())
            .color(byteui::theme::color::current().cream),
        iced_widget::space::horizontal(),
        icons::icon_button_entry(
            icons::IconKind::RefreshCw,
            byteui::theme::icon_size::row(),
            false,
            ws_state.refresh_pending,
            hover.refresh,
            false,
            byteui::theme::geometry::tab_button_size(),
            !ws_state.refresh_pending,
            Message::RefreshProjectInfo,
            |hovered| Message::ToolbarHover(ProjectToolbarTarget::Refresh, hovered),
            t("refresh", "Refresh", locale),
        ),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center)
    .into();
    content = content.push(usage_row.map(|m| display.wrap(m)));

    // 「项目文档」下的文件树项都包在 iced button 里,button 默认左内边距 10px;
    // 为与之左对齐,标签行统一左缩 10px,值文本缩进到与文件树文件名同列。
    let tree_indent = 10.0;
    let value_indent = tree_indent + byteui::theme::icon_size::row() + 6.0;
    let root_dir_head: Element<'_, M, iced_widget::Theme, iced_renderer::Renderer> = container(
        row![
            icons::view(
                icons::IconKind::FolderDot,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().dim
            ),
            text(t("root_dir", "Project root", locale))
                .size(byteui::theme::font::label())
                .color(byteui::theme::color::current().dim),
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center),
    )
    .padding(iced_widget::core::Padding::new(0.0).left(tree_indent))
    .into();
    content = content.push(root_dir_head);
    content = content.push(
        row![
            iced_widget::Space::new().width(Length::Fixed(value_indent)),
            text(shorten_path(&p.path))
                .size(byteui::theme::font::caption())
                .color(byteui::theme::color::current().body),
        ]
        .align_y(iced_widget::core::Alignment::Center),
    );
    let remote_head: Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> = container(
        row![
            icons::view(
                icons::IconKind::FolderRoot,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().dim
            ),
            text(t("git_remote", "Git remote", locale))
                .size(byteui::theme::font::label())
                .color(byteui::theme::color::current().dim),
            iced_widget::space::horizontal(),
            // 尚未接入「添加 remote」流程,先与「项目文档」的 + 按钮对齐占位
            // (2026-09-17 用户确认暂不接功能);`interactive: false` 使其
            // 不挂 `on_press`,`on_select` 传 `Message::Noop` 纯粹满足签名。
            icons::icon_button_entry(
                icons::IconKind::Plus,
                byteui::theme::icon_size::row(),
                false,
                false,
                hover.remote_add,
                false,
                byteui::theme::geometry::tab_button_size(),
                false,
                Message::Noop,
                |hovered| Message::ToolbarHover(ProjectToolbarTarget::Remote, hovered),
                "",
            ),
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center),
    )
    .padding(iced_widget::core::Padding::new(0.0).left(tree_indent))
    .into();
    content = content.push(remote_head.map(|m| display.wrap(m)));
    if ws_state.remote_url.is_empty() {
        content = content.push(
            row![
                iced_widget::Space::new().width(Length::Fixed(value_indent)),
                text(t("unset", "Not set", locale))
                    .size(byteui::theme::font::caption())
                    .color(byteui::theme::color::current().dim),
            ]
            .align_y(iced_widget::core::Alignment::Center),
        );
    } else {
        for url in &ws_state.remote_url {
            content = content.push(
                row![
                    iced_widget::Space::new().width(Length::Fixed(value_indent)),
                    text(url.clone())
                        .size(byteui::theme::font::caption())
                        .color(byteui::theme::color::current().body),
                ]
                .align_y(iced_widget::core::Alignment::Center),
            );
        }
    }

    content = content.push(
        links_section(
            t("docs.title", "Project docs", locale),
            links::LinkTarget::Docs,
            ProjectToolbarTarget::Docs,
            hover.docs_add,
            &ws_state.links,
            &ws_state.expanded_link_dirs,
            &ws_state.selected_link,
            locale,
        )
        .map(|m| display.wrap(m)),
    );
    content = content.push(
        memory_section(
            locale,
            ws_state,
            hover.memory_import,
            now_ms(),
            display.tree_row_font_size(),
            display.line_height_factor(),
        )
        .map(|m| display.wrap(m)),
    );

    if let Some(err) = &ws_state.error {
        content = content.push(
            text(format!("⚠ {}", crate::i18n::t_from(err, display.locale())))
                .size(byteui::theme::font::label())
                .color(byteui::theme::color::current().red),
        );
    }

    let scroll = iced_widget::Scrollable::new(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .direction(iced_widget::scrollable::Direction::Vertical(
            byteui::interaction::scrollbar::scrollbar(),
        ))
        .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style());
    let mut body = column![head, scroll].spacing(0);
    if !ws_state.scaffold_popup_open {
        if let Some(run) = &ws_state.scaffold_run
            && run.started
            && !(run.skip_summary && ws_state.background_batch.is_some())
        {
            body = body.push(
                background_repair_row(&run.backfill, run.batch_id, run.cancel_pending, locale)
                    .map(|m| display.wrap(m)),
            );
        } else if let Some(bg) = &ws_state.background_batch {
            body = body.push(
                background_repair_row(&bg.backfill, Some(bg.batch_id), bg.cancel_pending, locale)
                    .map(|m| display.wrap(m)),
            );
        }
    }
    let body = body.push(project_footer_bar(locale).map(|m| display.wrap(m)));

    let base =
        container(body)
            .width(width)
            .height(Length::Fill)
            .style(
                move |_t: &iced_widget::Theme| iced_widget::container::Style {
                    // 可收起的 list 侧用 `bg`,不用 `panel`——`panel` 是配对
                    // 布局里不可收起那侧(`project_preview_pane`)的色,此前
                    // 这里写成 `panel` 在深色主题因 `bg == panel` 看不出来,
                    // 浅色/深色拆开后穿帮(2026-09-16 用户反馈"浅色主题-
                    // 项目面板的可收起部分颜色不对")。其它配对面板(Files/
                    // Todo/SSH/Database/Agent/Conversations)要么走
                    // `theme::region::project_pane()`(已改 BG)要么直接硬编
                    // 码 `bg`,只有这里当时手滑写成了 `panel`。
                    background: Some(byteui::theme::color::current().bg.into()),
                    border: outer,
                    ..iced_widget::container::Style::default()
                },
            );

    // 「删除项目」确认框 / 「修复项目」进度弹窗**不**在这里叠(此前的
    // panel-level `stack!` 只在本面板的 `width` 范围内居中,而不是整个
    // 软件窗体——2026-09-15 改为窗口级 overlay,由 `app.rs` 顶层
    // `popped` 分支挂载,同 `todo::clear_confirm_popup` 的既有口径,见
    // `project_delete_confirm_popup`/`scaffold_progress_popup` 文档。
    let base: Element<'_, M, iced_widget::Theme, iced_renderer::Renderer> = base.into();
    base
}

/// 项目信息面板底部 footer-bar,结构与文件树面板的 `git_footer_bar` 一致:
/// 1px `BORDER` 分隔线 + `padding([6, 8])` 容器。当前放「修复项目 / 删除项目」
/// 两个并排圆角按钮:「修复项目」触发 `RepairProject`(见 `spawn_repair_run`,
/// 弹出逐步骤进度弹窗),「删除项目」触发 `DeleteProjectRequest` 打开三选一
/// 确认弹窗(见 `project_delete_confirm_popup`)。
/// footer-bar 按钮的居中图标 + 文字内容:`button` 的 `layout::padded` 不会
/// 把 Shrink 宽度的内容居中(只贴左上角),要靠外层 `container` 自己撑满
/// `Length::Fill` 再 `align_x(Center)` 才能让图标+文字这组内容整体居中。
fn footer_button_label<'a>(
    icon: icons::IconKind,
    label: String,
    color: iced_widget::core::Color,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    container(
        row![
            icons::view(icon, byteui::theme::icon_size::row(), color),
            text(label).size(byteui::theme::font::label()).color(color),
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center),
    )
    .width(Length::Fill)
    .align_x(iced_widget::core::alignment::Horizontal::Center)
    .into()
}

/// 信息面板可收纳的最小宽度:拖拽 `Divider::ProjectSplit` 时,低于此宽度
/// 应直接把信息面板收起(等同点一次 footer 上方的收起按钮),而不是把下面
/// `project_footer_bar` 的「修复项目/删除项目」两个按钮挤到显示不全。
/// 数值按 `footer_button_label`/`project_footer_bar` 自身的间距/内边距公式
/// 推出,不是拍脑袋常量——改这两个函数的图标/文案/间距/内边距时要跟着调:
/// 单按钮 ≈ 图标(`icon_size::row`) + 图标文字间距(6) + 四字 CJK 文案
/// (按 `font::label` 每字约 1em 估) + 按钮左右 padding(8×2);两个按钮
/// + 按钮间 spacing(6) + 外层 footer container 左右 padding(8×2)。
pub fn footer_min_width() -> f32 {
    let icon = byteui::theme::icon_size::row();
    let label_px = byteui::theme::font::label() as f32;
    let button_w = icon + 6.0 + label_px * 4.0 + 16.0;
    button_w * 2.0 + 6.0 + 16.0
}

/// 弹窗关掉后仍留在面板上的修复进度条:补总结在后台继续,并允许取消排队任务。
/// 重启后从 dozerd 认领的后台批次也用这一行显示。
fn background_repair_row<'a>(
    backfill: &'a BackfillStepState,
    batch_id: Option<i64>,
    cancel_pending: bool,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    let (glyph, glyph_color, detail) = match backfill {
        BackfillStepState::Pending => (
            "…",
            colors.gold,
            t("scaffold.background_running", "Repairing project…", locale),
        ),
        BackfillStepState::Running(p) => (
            "…",
            colors.gold,
            t_args(
                "scaffold.backfill_progress",
                "Summarizing {completed}/{total}",
                locale,
                &[
                    ("completed", &p.completed.to_string()),
                    ("total", &p.total.to_string()),
                ],
            ),
        ),
        BackfillStepState::Failed(error) => ("!", colors.red, crate::i18n::t_from(error, locale)),
        BackfillStepState::Skipped => (
            "—",
            colors.dim,
            t(
                "scaffold.backfill_skipped",
                "Skipped (a summary batch is already running)",
                locale,
            ),
        ),
        BackfillStepState::Done(p) if p.cancelled > 0 && p.failed == 0 => (
            "!",
            colors.gold,
            t_args(
                "scaffold.backfill_cancelled",
                "Cancelled {cancelled}",
                locale,
                &[("cancelled", &p.cancelled.to_string())],
            ),
        ),
        BackfillStepState::Done(p) if p.failed > 0 => (
            "!",
            colors.red,
            t_args(
                "scaffold.backfill_done_failed",
                "Succeeded {succeeded} / failed {failed} / skipped {skipped}",
                locale,
                &[
                    ("succeeded", &p.succeeded.to_string()),
                    ("failed", &p.failed.to_string()),
                    ("skipped", &p.skipped.to_string()),
                ],
            ),
        ),
        BackfillStepState::Done(p) => (
            "✓",
            colors.green,
            t_args(
                "scaffold.backfill_done",
                "Succeeded {succeeded} / skipped {skipped}",
                locale,
                &[
                    ("succeeded", &p.succeeded.to_string()),
                    ("skipped", &p.skipped.to_string()),
                ],
            ),
        ),
    };
    let mut row_content = row![
        text(glyph)
            .size(byteui::theme::font::body())
            .color(glyph_color),
        text(detail)
            .size(byteui::theme::font::caption())
            .color(colors.body)
            .width(Length::Fill),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center);
    let running = !matches!(
        backfill,
        BackfillStepState::Done(_) | BackfillStepState::Skipped | BackfillStepState::Failed(_)
    );
    if running && batch_id.is_some() {
        row_content = row_content.push(scaffold_action_maybe(
            t("scaffold.cancel_summary", "Cancel queued", locale),
            colors.red,
            (!cancel_pending).then_some(Message::SummaryBackfillCancel),
        ));
    }
    if !running {
        row_content = row_content.push(scaffold_action_maybe(
            t("scaffold.close", "Close", locale),
            colors.dim,
            Some(Message::ScaffoldPopupClose),
        ));
    }
    let top_line = container(iced_widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(
            move |_t: &iced_widget::Theme| iced_widget::container::Style {
                background: Some(colors.border.into()),
                ..iced_widget::container::Style::default()
            },
        );
    container(column![top_line, row_content].spacing(4))
        .width(Length::Fill)
        .padding([6, 8])
        .into()
}

fn project_footer_bar<'a>(
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let repair = button(footer_button_label(
        icons::IconKind::BriefcaseMedical,
        t("footer.repair", "Repair project", locale),
        byteui::theme::color::current().dim,
    ))
    .on_press(Message::RepairProject)
    .width(Length::Fill)
    .padding([6, 8])
    .style(|_t: &iced_widget::Theme, s| iced_widget::button::Style {
        background: Some(byteui::theme::color::current().bg.into()),
        border: Border {
            color: byteui::feedback::dialog::action_button_border_color(s),
            width: 1.0,
            radius: 4.0.into(),
        },
        text_color: byteui::theme::color::current().dim,
        ..iced_widget::button::Style::default()
    });

    let delete = button(footer_button_label(
        icons::IconKind::FolderX,
        t("footer.delete", "Delete project", locale),
        byteui::theme::color::current().red,
    ))
    .on_press(Message::DeleteProjectRequest)
    .width(Length::Fill)
    .padding([6, 8])
    .style(|_t: &iced_widget::Theme, s| iced_widget::button::Style {
        background: Some(byteui::theme::color::current().bg.into()),
        border: Border {
            color: byteui::feedback::dialog::action_button_border_color(s),
            width: 1.0,
            radius: 4.0.into(),
        },
        text_color: byteui::theme::color::current().red,
        ..iced_widget::button::Style::default()
    });

    let bar = row![repair, delete]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center);

    let top_line = container(iced_widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(|_t: &iced_widget::Theme| iced_widget::container::Style {
            background: Some(byteui::theme::color::current().border.into()),
            ..iced_widget::container::Style::default()
        });

    let col = column![top_line, bar].spacing(4);

    container(col)
        .width(Length::Fill)
        .padding([6, 8])
        .style(|_t: &iced_widget::Theme| iced_widget::container::Style {
            background: None,
            ..iced_widget::container::Style::default()
        })
        .into()
}

/// "修复项目"弹窗单行:左侧状态符号 + 步骤名 + 右侧简短详情文字。
fn scaffold_step_row<'a>(
    label_key: &'static str,
    state: &'a ScaffoldStepState,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let (glyph, glyph_color, detail): (&str, iced_widget::core::Color, String) = match state {
        ScaffoldStepState::Pending => ("○", byteui::theme::color::current().dim, String::new()),
        ScaffoldStepState::Running => (
            "…",
            byteui::theme::color::current().gold,
            t("scaffold.running", "In progress", locale),
        ),
        ScaffoldStepState::Done(scaffold::ScaffoldStepResult::AlreadyOk) => (
            "✓",
            byteui::theme::color::current().green,
            t("scaffold.already_ok", "Up to date", locale),
        ),
        ScaffoldStepState::Done(scaffold::ScaffoldStepResult::Created(msg)) => (
            "✓",
            byteui::theme::color::current().green,
            crate::i18n::t_from(msg, locale),
        ),
        ScaffoldStepState::Done(scaffold::ScaffoldStepResult::Failed(msg)) => (
            "✗",
            byteui::theme::color::current().red,
            crate::i18n::t_from(msg, locale),
        ),
    };
    let label = t(label_key, scaffold::step_label_fallback(label_key), locale);
    row![
        text(glyph)
            .size(byteui::theme::font::body())
            .color(glyph_color),
        text(label)
            .size(byteui::theme::font::label())
            .color(byteui::theme::color::current().cream)
            .width(Length::Fixed(140.0)),
        text(detail)
            .size(byteui::theme::font::caption())
            .color(byteui::theme::color::current().dim),
    ]
    .spacing(8)
    .align_y(iced_widget::core::Alignment::Center)
    .into()
}

fn scaffold_backfill_row<'a>(
    state: &'a BackfillStepState,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let (glyph, glyph_color, detail) = match state {
        BackfillStepState::Pending => (
            "○".to_string(),
            byteui::theme::color::current().dim,
            String::new(),
        ),
        BackfillStepState::Running(p) => (
            "…".to_string(),
            byteui::theme::color::current().gold,
            format!("{}/{}", p.completed, p.total),
        ),
        BackfillStepState::Failed(error) => (
            "!".to_string(),
            byteui::theme::color::current().red,
            crate::i18n::t_from(error, locale),
        ),
        BackfillStepState::Skipped => (
            "—".to_string(),
            byteui::theme::color::current().dim,
            t(
                "scaffold.backfill_skipped",
                "Skipped (a summary batch is already running)",
                locale,
            ),
        ),
        BackfillStepState::Done(p) if p.total == 0 => (
            "✓".to_string(),
            byteui::theme::color::current().green,
            t("scaffold.backfill_none", "Nothing to backfill", locale),
        ),
        BackfillStepState::Done(p) if p.cancelled > 0 && p.failed == 0 => (
            "!".to_string(),
            byteui::theme::color::current().gold,
            t_args(
                "scaffold.backfill_cancelled",
                "Cancelled {cancelled}",
                locale,
                &[("cancelled", &p.cancelled.to_string())],
            ),
        ),
        BackfillStepState::Done(p) if p.failed > 0 => (
            "!".to_string(),
            byteui::theme::color::current().red,
            t_args(
                "scaffold.backfill_done_failed",
                "Succeeded {succeeded} / failed {failed} / skipped {skipped}",
                locale,
                &[
                    ("succeeded", &p.succeeded.to_string()),
                    ("failed", &p.failed.to_string()),
                    ("skipped", &p.skipped.to_string()),
                ],
            ),
        ),
        BackfillStepState::Done(p) => (
            "✓".to_string(),
            byteui::theme::color::current().green,
            t_args(
                "scaffold.backfill_done",
                "Succeeded {succeeded} / skipped {skipped}",
                locale,
                &[
                    ("succeeded", &p.succeeded.to_string()),
                    ("skipped", &p.skipped.to_string()),
                ],
            ),
        ),
    };
    row![
        text(glyph)
            .size(byteui::theme::font::body())
            .color(glyph_color),
        text(t("scaffold.backfill_label", "Summarize", locale))
            .size(byteui::theme::font::label())
            .color(byteui::theme::color::current().cream)
            .width(Length::Fixed(140.0)),
        text(detail)
            .size(byteui::theme::font::caption())
            .color(byteui::theme::color::current().dim),
    ]
    .spacing(8)
    .align_y(iced_widget::core::Alignment::Center)
    .into()
}

/// 两张弹窗卡片的产品差异:不带 agent 转录的产品(Digger)隐藏"agent 缓存"那一档和"总结"那一行;
/// `product` 是文案里的产品名(Dozer 传 `"dozer"`,文案与抽库前逐字相同)。
#[derive(Debug, Clone, Copy)]
pub struct CardOptions<'a> {
    pub agent_history: bool,
    pub product: &'a str,
}

fn scaffold_preview_note<'a>(
    preview: &'a ScaffoldPreviewState,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    match preview {
        ScaffoldPreviewState::Loading => {
            text(t("scaffold.preview.loading", "Counting summaries…", locale))
                .size(byteui::theme::font::caption())
                .color(colors.dim)
                .into()
        }
        ScaffoldPreviewState::Failed(error) => {
            text(format!("! {}", crate::i18n::t_from(error, locale)))
                .size(byteui::theme::font::caption())
                .color(colors.red)
                .into()
        }
        ScaffoldPreviewState::Loaded(preview) => {
            let mut col = column![].spacing(4).width(Length::Fill);
            if let Some(active) = &preview.active_batch {
                let completed = active
                    .total
                    .saturating_sub(active.queued)
                    .saturating_sub(active.running);
                col = col.push(
                    text(t_args(
                        "scaffold.preview.active",
                        "A summary batch is already running ({completed}/{total}). Starting repair will skip summarizing.",
                        locale,
                        &[
                            ("completed", &completed.to_string()),
                            ("total", &active.total.to_string()),
                        ],
                    ))
                    .size(byteui::theme::font::caption())
                    .color(colors.gold),
                );
            } else if preview.to_generate == 0 {
                col = col.push(
                    text(t_args(
                        "scaffold.preview.up_to_date",
                        "No summaries need generating (skipped {skipped}).",
                        locale,
                        &[("skipped", &preview.skipped.to_string())],
                    ))
                    .size(byteui::theme::font::caption())
                    .color(colors.body),
                );
            } else {
                col = col.push(
                    text(t_args(
                        "scaffold.preview.count",
                        "Will generate {n} summaries (skipped {skipped}).",
                        locale,
                        &[
                            ("n", &preview.to_generate.to_string()),
                            ("skipped", &preview.skipped.to_string()),
                        ],
                    ))
                    .size(byteui::theme::font::caption())
                    .color(colors.body),
                );
            }
            col.into()
        }
    }
}

fn scaffold_action_maybe<'a>(
    label: String,
    color: iced_widget::core::Color,
    msg: Option<Message>,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let enabled = msg.is_some();
    button(
        text(label)
            .size(byteui::theme::font::label())
            .color(if enabled {
                color
            } else {
                byteui::theme::color::current().dim
            }),
    )
    .on_press_maybe(msg)
    .padding([6, 12])
    .style(byteui::feedback::dialog::action_button_style(color))
    .into()
}

/// "修复项目"弹窗的内容(卡片本体):由独立原生窗口宿主
/// `platform::project_scaffold_overlay` 渲染。打开时只解释步骤并只读预览
/// 将生成的摘要条数;点"开始修复"后才真正执行。弹窗可随时关闭,提交批次后
/// 摘要在后台继续,进度在面板底部的进度条上可见。
pub fn project_scaffold_card<'a>(
    ws_state: &'a WorkspaceState,
    locale: &'a str,
    options: CardOptions<'a>,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let Some(run) = &ws_state.scaffold_run else {
        return container(column![]).into();
    };
    let colors = byteui::theme::color::current();
    let mut rows = column![].spacing(10);
    for (label_key, state) in &run.steps {
        rows = rows.push(scaffold_step_row(label_key, state, locale));
    }
    if options.agent_history {
        rows = rows.push(scaffold_backfill_row(&run.backfill, locale));
        if !run.started {
            rows = rows.push(scaffold_preview_note(&run.preview, locale));
        }
    }

    let active_batch = match &run.preview {
        ScaffoldPreviewState::Loaded(preview) => preview.active_batch.is_some(),
        _ => false,
    };
    let can_start = !run.started && matches!(&run.preview, ScaffoldPreviewState::Loaded(_));
    let can_cancel = !run.cancel_pending
        && (run.batch_id.is_some() || active_batch)
        && !matches!(
            run.backfill,
            BackfillStepState::Done(_) | BackfillStepState::Skipped | BackfillStepState::Failed(_)
        );
    let close_btn = scaffold_action_maybe(
        t("scaffold.close", "Close", locale),
        colors.dim,
        Some(Message::ScaffoldPopupClose),
    );
    let mut buttons = row![].spacing(8);
    if !run.started {
        buttons = buttons.push(scaffold_action_maybe(
            t("scaffold.start", "Start repair", locale),
            colors.gold,
            can_start.then_some(Message::ScaffoldStart),
        ));
        if matches!(run.preview, ScaffoldPreviewState::Failed(_)) {
            buttons = buttons.push(scaffold_action_maybe(
                t("scaffold.preview.retry", "Try again", locale),
                colors.dim,
                Some(Message::ScaffoldPreviewRetry),
            ));
        }
    }
    if can_cancel {
        buttons = buttons.push(scaffold_action_maybe(
            t("scaffold.cancel_summary", "Cancel queued", locale),
            colors.red,
            Some(Message::SummaryBackfillCancel),
        ));
    }
    buttons = buttons.push(close_btn);

    let title = row![
        icons::view(
            icons::IconKind::Briefcase,
            byteui::theme::icon_size::row(),
            colors.cream,
        ),
        text(t("scaffold.title", "Repair project", locale))
            .size(byteui::theme::font::subtitle())
            .color(colors.cream),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center);

    let card = column![title, rows, byteui::feedback::dialog::actions(buttons),].spacing(14);

    // 宽度撑满宿主窗口(整窗逻辑尺寸由
    // `project_scaffold_overlay::card_logical_size` 给定)。
    let dialog = container(card)
        .width(Length::Fill)
        .padding(16)
        .style(byteui::feedback::dialog::card_style);

    // 之前这里直接返回卡片本体,在外层 `stack!` 里默认贴左上角——同类
    // "删除项目"确认弹窗(`project_delete_confirm_popup`)/SSH 删主机确认
    // (`ssh.rs::delete_confirm_popup`)都套了一层 `Fill` + `Center` 才居中,
    // 这里漏了这一层,视觉上不像"普通弹窗"(2026-09-15 修复)。
    container(dialog)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(iced_widget::core::alignment::Horizontal::Center)
        .align_y(iced_widget::core::alignment::Vertical::Center)
        .into()
}

/// 「删除项目」三选一确认弹窗,视觉模板同 `ssh.rs::delete_confirm_popup`
/// (卡片 + 取消/确认按钮)。单选行复用 `ssh.rs::radio_dot` 的视觉语言
/// (选中态 GOLD 实心描边,未选中态空心 BORDER 描边)——ssh 的 `radio_dot`
/// 绑定在 `ssh::Message` 上、跨模块复用不了类型,这里就地画一份同样的视觉。
/// 窗口级 overlay,由 `platform::project_delete_overlay` 的独立原生窗口
/// 宿主渲染(见其调用点注释),`pub` 是为了让那边能调到。
pub fn project_delete_card<'a>(
    ws_state: &'a WorkspaceState,
    locale: &'a str,
    options: CardOptions<'a>,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let selected = ws_state
        .delete_pending
        .unwrap_or(delete::DeleteScope::DozerOnly);

    let radio_row = |scope: delete::DeleteScope, label: String| {
        let is_selected = selected == scope;
        let dot = container(iced_widget::Space::new())
            .width(Length::Fixed(10.0))
            .height(Length::Fixed(10.0))
            .style(
                move |_t: &iced_widget::Theme| iced_widget::container::Style {
                    background: if is_selected {
                        Some(byteui::theme::color::current().gold.into())
                    } else {
                        None
                    },
                    border: if is_selected {
                        Border {
                            color: byteui::theme::color::current().gold,
                            width: 1.5,
                            radius: 5.0.into(),
                        }
                    } else {
                        Border {
                            color: byteui::theme::color::current().border,
                            width: 1.5,
                            radius: 5.0.into(),
                        }
                    },
                    ..iced_widget::container::Style::default()
                },
            );
        let ring = container(dot)
            .width(Length::Fixed(16.0))
            .height(Length::Fixed(16.0))
            .align_x(iced_widget::core::alignment::Horizontal::Center)
            .align_y(iced_widget::core::alignment::Vertical::Center);
        MouseArea::new(
            row![
                ring,
                text(label)
                    .size(byteui::theme::font::body())
                    .color(byteui::theme::color::current().cream),
            ]
            .spacing(6)
            .align_y(iced_widget::core::alignment::Vertical::Center),
        )
        .interaction(iced_widget::core::mouse::Interaction::Pointer)
        .on_press(Message::DeleteProjectScopeSelect(scope))
    };

    let cancel = button(
        text(t("delete.cancel", "Cancel", locale))
            .size(byteui::theme::font::label())
            .color(byteui::theme::color::current().dim),
    )
    .on_press(Message::DeleteProjectCancel)
    .padding([6, 12])
    .style(byteui::feedback::dialog::action_button_style(
        byteui::theme::color::current().dim,
    ));
    let confirm = button(
        text(t("delete.confirm", "Delete", locale))
            .size(byteui::theme::font::label())
            .color(byteui::theme::color::current().red),
    )
    .on_press(Message::DeleteProjectConfirm)
    .padding([6, 12])
    .style(byteui::feedback::dialog::action_button_style(
        byteui::theme::color::current().red,
    ));

    let title = row![
        icons::view(
            icons::IconKind::FolderX,
            byteui::theme::icon_size::row(),
            byteui::theme::color::current().cream,
        ),
        text(t("delete.title", "Delete project", locale))
            .size(byteui::theme::font::subtitle())
            .color(byteui::theme::color::current().cream),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center);

    let mut scopes = column![radio_row(
        delete::DeleteScope::DozerOnly,
        t_args(
            "delete.scope.dozer",
            "Only {product} registration and cache files",
            locale,
            &[("product", options.product)],
        ),
    )]
    .spacing(8);
    if options.agent_history {
        scopes = scopes.push(radio_row(
            delete::DeleteScope::WithAgentCache,
            t(
                "delete.scope.agent",
                "Above + all agent cached data",
                locale,
            ),
        ));
    }
    scopes = scopes.push(radio_row(
        delete::DeleteScope::WithProjectFiles,
        t(
            "delete.scope.project",
            "Above + project files and VCS repository",
            locale,
        ),
    ));

    let dialog = container(
        column![
            title,
            text(t(
                "delete.hint",
                "Choose a scope; items are moved to the system Trash (recoverable).",
                locale,
            ))
            .size(byteui::theme::font::label())
            .color(byteui::theme::color::current().dim),
            scopes,
            byteui::feedback::dialog::actions(row![cancel, confirm].spacing(8)),
        ]
        .spacing(12),
    )
    // 宽度撑满宿主窗口(整窗逻辑尺寸由 `project_delete_overlay::card_logical_size`
    // 给定)。
    .width(Length::Fill)
    .padding(16)
    .style(byteui::feedback::dialog::card_style);

    container(dialog)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(iced_widget::core::alignment::Horizontal::Center)
        .align_y(iced_widget::core::alignment::Vertical::Center)
        .into()
}

/// 把可能很长的绝对路径压缩成一行可读字符串:超过 `MAX` 个字符时保留首尾、
/// 中间用 `…` 代替,避免项目面板被长路径撑破。
fn shorten_path(p: &str) -> String {
    const MAX: usize = 48;
    let chars: Vec<char> = p.chars().collect();
    if chars.len() <= MAX {
        return p.to_string();
    }
    let keep = MAX - 1;
    let head_len = keep / 2;
    let tail_len = keep - head_len;
    let head: String = chars[..head_len].iter().collect();
    let tail: String = chars[chars.len() - tail_len..].iter().collect();
    format!("{head}…{tail}")
}

/// 相对时间文案:刚刚 / N 分钟前 / N 小时前 / N 天前。与 Dozer
/// `workspace::relative_time_text` 逐字一致(只在库内解析本面板文案)。
fn relative_time_text(locale: &str, modified_ms: u64, now_ms: u64) -> String {
    let ago = now_ms.saturating_sub(modified_ms) / 1000;
    if ago < 60 {
        t("time.just_now", "Just now", locale)
    } else if ago < 3600 {
        t_args(
            "time.minutes_ago",
            "{n} minutes ago",
            locale,
            &[("n", &(ago / 60).to_string())],
        )
    } else if ago < 86400 {
        t_args(
            "time.hours_ago",
            "{n} hours ago",
            locale,
            &[("n", &(ago / 3600).to_string())],
        )
    } else {
        t_args(
            "time.days_ago",
            "{n} days ago",
            locale,
            &[("n", &(ago / 86400).to_string())],
        )
    }
}

/// 当前 Unix 毫秒时间戳,供记忆列表的相对时间显示用;取不到系统时间时
/// 退化为 0(`relative_time_text` 会算成"很久以前",不 panic)。
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 共享记忆区:标题行(样式对齐「项目文档」的 `links_section`:CircleSmall
/// 图标 + cream 标签 + 导入图标按钮)+ 可选的新建表单 + 记忆树。
/// 记忆树样式/交互对齐文件树;行点击进详情(`Message::MemoryDetailOpen`)。
fn memory_section<'a>(
    locale: &'a str,
    ws_state: &'a WorkspaceState,
    hover_t: f32,
    now_ms: u64,
    row_font_size: f32,
    line_height_factor: f32,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let memories = &ws_state.memories;
    let mut col = column![].spacing(6).width(Length::Fill);
    let import = ws_state.supports_import.then(|| {
        icons::icon_button_entry(
            icons::IconKind::Import,
            byteui::theme::icon_size::row(),
            false,
            false,
            hover_t,
            false,
            byteui::theme::geometry::tab_button_size(),
            true,
            Message::MemoryImport,
            |hovered| Message::ToolbarHover(ProjectToolbarTarget::MemoryImport, hovered),
            t("memory.import", "Import existing", locale),
        )
    });
    col = col.push(
        row![
            icons::view(
                icons::IconKind::CircleSmall,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().cream
            ),
            text(t("memory.title", "Shared memory", locale))
                .size(byteui::theme::font::label())
                .color(byteui::theme::color::current().cream),
            iced_widget::space::horizontal(),
            import,
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center),
    );
    let category = ws_state.memory_category;
    let mut category_row = row![].spacing(4);
    for (value, key, fallback) in [
        (
            MemoryCategoryFilter::All,
            "memory.category.all",
            "All categories",
        ),
        (
            MemoryCategoryFilter::Project,
            "memory.category.project",
            "project",
        ),
        (
            MemoryCategoryFilter::Feedback,
            "memory.category.feedback",
            "feedback",
        ),
        (
            MemoryCategoryFilter::Reference,
            "memory.category.reference",
            "reference",
        ),
    ] {
        category_row = category_row.push(filter_tab(
            t(key, fallback, locale),
            value == category,
            Message::MemoryCategoryFilterSelect(value),
        ));
    }
    col = col.push(category_row.wrap());

    if let Some(draft) = &ws_state.memory_create_draft {
        col = col.push(
            column![
                byteui::form::input_text::view(
                    &t("memory.field.title", "Title", locale),
                    &draft.title,
                    false,
                    Some(memory_field::CREATE_TITLE.into()),
                    false,
                    None,
                    false,
                    Message::MemoryCreateTitleInput,
                ),
                byteui::form::input_text::view(
                    &t(
                        "memory.field.kind",
                        "Category (user/feedback/project/reference)",
                        locale
                    ),
                    &draft.kind,
                    false,
                    Some(memory_field::CREATE_KIND.into()),
                    false,
                    None,
                    false,
                    Message::MemoryCreateKindInput,
                ),
                byteui::form::input_text::view(
                    &t("memory.field.description", "One-line summary", locale),
                    &draft.description,
                    false,
                    Some(memory_field::CREATE_DESCRIPTION.into()),
                    false,
                    None,
                    false,
                    Message::MemoryCreateDescriptionInput,
                ),
                byteui::form::text_area::view(
                    &draft.body,
                    &t("memory.field.body", "Body", locale),
                    Some(memory_field::CREATE_BODY.into()),
                    false,
                    None,
                    Message::MemoryCreateBodyAction,
                ),
                row![
                    dialog_action(
                        t("memory.save", "Save", locale),
                        byteui::theme::color::current().gold,
                        Message::MemoryCreateSubmit,
                    ),
                    dialog_action(
                        t("memory.cancel", "Cancel", locale),
                        byteui::theme::color::current().dim,
                        Message::MemoryCreateCancel,
                    ),
                ]
                .spacing(8),
            ]
            .spacing(4),
        );
    }

    if !ws_state.memory_checked.is_empty() {
        let n = ws_state.memory_checked.len().to_string();
        let batch_btn = |label: String, action: ReviewAction, color: Color| {
            dialog_action(label, color, Message::MemoryBatch(action))
        };
        col = col.push(
            row![
                text(t_args(
                    "memory.batch.selected",
                    "{n} selected",
                    locale,
                    &[("n", &n)]
                ))
                .size(byteui::theme::font::caption_sm())
                .color(byteui::theme::color::current().dim),
                batch_btn(
                    t("memory.batch.confirm", "Confirm selected", locale),
                    ReviewAction::Confirm,
                    byteui::theme::color::current().gold,
                ),
                batch_btn(
                    t("memory.batch.reject", "Reject selected", locale),
                    ReviewAction::Reject,
                    byteui::theme::color::current().red,
                ),
                batch_btn(
                    t("memory.batch.obsolete", "Mark selected obsolete", locale),
                    ReviewAction::MarkObsolete,
                    byteui::theme::color::current().dim,
                ),
            ]
            .spacing(4)
            .wrap(),
        );
    }

    let mut tree = column![]
        .spacing(byteui::theme::icon_size::tree_row_gap())
        .width(Length::Fill);
    let mut has_rows = false;
    let visible_memories: Vec<&dozer_model::MemoryInfo> = memories
        .iter()
        .filter(|m| ws_state.memory_category.matches(&m.kind))
        .collect();

    for state in MemoryStateFolder::ENTRIES {
        let mut by_kind: std::collections::BTreeMap<(u8, &str), Vec<&dozer_model::MemoryInfo>> =
            Default::default();
        for m in visible_memories
            .iter()
            .copied()
            .filter(|m| MemoryStateFolder::of(m.review_state) == state)
        {
            by_kind.entry(kind_order(&m.kind)).or_default().push(m);
        }
        let count: usize = by_kind.values().map(Vec::len).sum();
        // 空文件夹不显示。
        if count == 0 {
            continue;
        }
        has_rows = true;
        let mut label = format!("{} ({count})", state_folder_label(state, locale));
        let revisions = by_kind
            .values()
            .flatten()
            .filter(|m| m.has_revision)
            .count();
        if revisions > 0 {
            label.push_str(&format!(
                " · {}",
                t_args(
                    "memory.folder.revisions",
                    "{n} to review",
                    locale,
                    &[("n", &revisions.to_string())],
                )
            ));
        }
        let folder = MemoryFolder::State(state);
        let open = folder_open(&ws_state.memory_toggled, &folder);
        tree = tree.push(folder_row(
            label,
            open,
            0,
            folder,
            None,
            row_font_size,
            line_height_factor,
        ));
        if !open {
            continue;
        }
        for ((_, kind), entries) in by_kind {
            let folder = MemoryFolder::Kind(state, kind.to_string());
            let open = folder_open(&ws_state.memory_toggled, &folder);
            let label = format!("{kind} ({})", entries.len());
            tree = tree.push(folder_row(
                label,
                open,
                1,
                folder,
                Some(kind.to_string()),
                row_font_size,
                line_height_factor,
            ));
            if !open {
                continue;
            }
            for m in entries {
                tree = tree.push(memory_row(
                    locale,
                    ws_state,
                    m,
                    now_ms,
                    row_font_size,
                    line_height_factor,
                ));
            }
        }
    }

    let rules_open = if rules_folder_visible(ws_state) {
        has_rows = true;
        let folder = MemoryFolder::State(MemoryStateFolder::Rules);
        let open = folder_open(&ws_state.memory_toggled, &folder);
        tree = tree.push(folder_row(
            rules::view::tab_label(
                &ws_state.rules,
                !ws_state.reference_changes.is_empty(),
                locale,
            ),
            open,
            0,
            folder,
            None,
            row_font_size,
            line_height_factor,
        ));
        open
    } else {
        false
    };

    if !has_rows && (!memories.is_empty() || !ws_state.supports_rules) {
        tree = tree.push(
            container(
                text(t("memory.empty", "Nothing here", locale))
                    .size(byteui::theme::font::caption())
                    .color(byteui::theme::color::current().dim),
            )
            .width(Length::Fill)
            .padding([4, 6]),
        );
    }

    // 整棵记忆树可右键"新建记忆";类型文件夹行内另有带该类型的右键目标
    // (子 MouseArea 先捕获右键)。
    let tree_area = MouseArea::new(tree).on_right_press(Message::MemoryContextMenu { kind: None });
    col = col.push(tree_area);

    if rules_open {
        return rules::view::rule_list(col, ws_state, locale).into();
    }

    col.into()
}

fn state_folder_label(state: MemoryStateFolder, locale: &str) -> String {
    state_label(
        match state {
            MemoryStateFolder::Pending => ReviewState::Pending,
            MemoryStateFolder::Confirmed => ReviewState::Confirmed,
            MemoryStateFolder::Rejected => ReviewState::Rejected,
            MemoryStateFolder::Obsolete => ReviewState::Obsolete,
            MemoryStateFolder::Rules => ReviewState::Rule,
        },
        locale,
    )
}

/// 树行按钮样式:与文件树同一套选中/hover 配色(选中 `cream` 半透明底,
/// 悬停 `tab_hover` 半透明底,圆角 6px)。
fn tree_row_button_style(selected: bool, hovered: bool) -> iced_widget::button::Style {
    let colors = byteui::theme::color::current();
    iced_widget::button::Style {
        background: if selected {
            Some(
                Color {
                    a: 0.3,
                    ..colors.cream
                }
                .into(),
            )
        } else if hovered {
            Some(
                Color {
                    a: 0.3,
                    ..colors.tab_hover
                }
                .into(),
            )
        } else {
            None
        },
        text_color: if selected { colors.cream } else { colors.body },
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        ..iced_widget::button::Style::default()
    }
}

/// 记忆树里的一行文件夹(样式/交互对齐文件树目录行)。
fn folder_row<'a>(
    label: String,
    open: bool,
    depth: usize,
    folder: MemoryFolder,
    right_click_kind: Option<String>,
    font_size: f32,
    line_height_factor: f32,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    let icon_color = colors.dim;
    let name_color = colors.body;
    let chevron = if open {
        icons::IconKind::ChevronDown
    } else {
        icons::IconKind::ChevronRight
    };
    let folder_icon = if open {
        icons::IconKind::FolderOpen
    } else {
        icons::IconKind::Folder
    };
    let toggle_folder = folder.clone();
    let chevron_el: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        MouseArea::new(icons::view(
            chevron,
            byteui::theme::icon_size::chevron(),
            icon_color,
        ))
        .on_press(Message::MemoryFolderToggle(toggle_folder))
        .interaction(iced_widget::core::mouse::Interaction::Pointer)
        .into();
    let line = row![
        text("  ".repeat(depth))
            .size(font_size)
            .line_height(LineHeight::Relative(line_height_factor))
            .color(name_color),
        row![
            chevron_el,
            icons::view(folder_icon, byteui::theme::icon_size::row(), icon_color),
        ]
        .spacing(byteui::theme::icon_size::tree_row_gap())
        .align_y(iced_widget::core::Alignment::Center),
        text(label)
            .size(font_size)
            .line_height(LineHeight::Relative(line_height_factor))
            .color(name_color),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center);
    let row_btn = button(line)
        .width(Length::Fill)
        .on_press(Message::MemoryFolderToggle(folder))
        .style(|_t, status| {
            let hovered = matches!(
                status,
                iced_widget::button::Status::Hovered | iced_widget::button::Status::Pressed
            );
            tree_row_button_style(false, hovered)
        });
    MouseArea::new(row_btn)
        .on_right_press(Message::MemoryContextMenu {
            kind: right_click_kind,
        })
        .into()
}

/// 记忆条目:勾选框 + 作为树叶子行的标题、摘要、来源与更新信息。
fn memory_row<'a>(
    locale: &'a str,
    ws_state: &'a WorkspaceState,
    m: &'a dozer_model::MemoryInfo,
    now_ms: u64,
    font_size: f32,
    line_height_factor: f32,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    let selected = ws_state
        .active_memory_id()
        .or_else(|| ws_state.memory_detail.as_ref().map(|d| d.id))
        == Some(m.id);
    let icon_color = if selected { colors.cream } else { colors.dim };
    let name_color = if selected { colors.cream } else { colors.body };
    let mut status = vec![
        state_label(m.review_state, locale),
        source_label(m.source, locale),
    ];
    if m.update_count > 0 {
        status.push(t_args(
            "memory.update_count",
            "updated {n}×",
            locale,
            &[("n", &m.update_count.to_string())],
        ));
    }
    if m.has_revision {
        status.push(t("memory.has_revision", "has a proposed revision", locale));
    }
    let updated_line = t_args(
        "memory.updated_by",
        "Last updated by {author} at {time}",
        locale,
        &[
            ("author", &m.updated_by),
            ("time", &relative_time_text(locale, m.updated_ms, now_ms)),
        ],
    );
    let checked = ws_state.memory_checked.contains_key(&m.id);
    let check_btn = button(
        text(if checked { "☑" } else { "☐" })
            .size(byteui::theme::font::body())
            .color(if checked { colors.gold } else { colors.dim }),
    )
    .on_press(Message::MemoryToggleChecked(m.id))
    .padding([2, 4]);
    let leaf_indent = font_size * 0.6 * 2.0 * 3.0
        + byteui::theme::icon_size::chevron()
        + byteui::theme::icon_size::tree_row_gap()
        + byteui::theme::icon_size::row()
        + 12.0;
    let title_row = row![
        text("  ".repeat(2))
            .size(font_size)
            .line_height(LineHeight::Relative(line_height_factor))
            .color(name_color),
        iced_widget::Space::new().width(Length::Fixed(
            byteui::theme::icon_size::chevron() + byteui::theme::icon_size::tree_row_gap()
        )),
        icons::view(
            icons::IconKind::FileText,
            byteui::theme::icon_size::row(),
            icon_color
        ),
        text(m.title.clone())
            .size(font_size)
            .line_height(LineHeight::Relative(line_height_factor))
            .color(name_color)
            .width(Length::Fill)
            .wrapping(iced_widget::core::text::Wrapping::WordOrGlyph),
        text(format!("[{}]", m.kind))
            .size(byteui::theme::font::caption_sm())
            .color(colors.dim)
            .wrapping(iced_widget::core::text::Wrapping::None),
    ]
    .spacing(6)
    .align_y(iced_widget::core::Alignment::Center);
    let row_content = column![
        title_row.width(Length::Fill),
        container(
            column![
                text(m.description.clone())
                    .size(byteui::theme::font::caption())
                    .line_height(LineHeight::Relative(line_height_factor))
                    .color(colors.dim)
                    .wrapping(iced_widget::core::text::Wrapping::WordOrGlyph),
                text(status.join(" · "))
                    .size(byteui::theme::font::caption_sm())
                    .line_height(LineHeight::Relative(line_height_factor))
                    .color(colors.dim),
                text(updated_line)
                    .size(byteui::theme::font::caption_sm())
                    .line_height(LineHeight::Relative(line_height_factor))
                    .color(colors.dim),
            ]
            .spacing(2),
        )
        .padding(iced_widget::core::Padding::ZERO.left(leaf_indent)),
    ]
    .spacing(2)
    .width(Length::Fill);
    let open_btn = button(row_content)
        .width(Length::Fill)
        .on_press(Message::MemoryDetailOpen(m.id))
        .style(move |_t, status| {
            let hovered = matches!(
                status,
                iced_widget::button::Status::Hovered | iced_widget::button::Status::Pressed
            );
            tree_row_button_style(selected, hovered)
        });
    let check_slot: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        if m.review_state == ReviewState::Rule {
            iced_widget::Space::new().width(Length::Fixed(0.0)).into()
        } else {
            container(check_btn)
                .padding(iced_widget::core::Padding::ZERO.top(2.0))
                .into()
        };
    row![check_slot, open_btn]
        .spacing(4)
        .align_y(iced_widget::core::Alignment::Start)
        .into()
}

/// 一个列表页签,外观同面板页签(选中 = 卡片底 + 描边)。
fn filter_tab<'a>(
    label: String,
    active: bool,
    on_press: Message,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    button(text(label).size(byteui::theme::font::caption()))
        .on_press(on_press)
        .padding([2, 8])
        .style(move |theme: &iced_widget::Theme, status| {
            let hover = match status {
                button::Status::Hovered | button::Status::Pressed => 1.0,
                _ => 0.0,
            };
            let tab = byteui::interaction::panel_tabs::tab_container_style(active, hover)(theme);
            button::Style {
                background: tab.background,
                border: tab.border,
                text_color: byteui::interaction::panel_tabs::title_color(active, hover),
                ..button::Style::default()
            }
        })
        .into()
}

fn state_label(state: ReviewState, locale: &str) -> String {
    let (key, fallback) = match state {
        ReviewState::Pending => ("memory.state.pending", "Pending"),
        ReviewState::Confirmed => ("memory.state.confirmed", "Confirmed"),
        ReviewState::Rule => ("memory.state.rule", "Rule"),
        ReviewState::Rejected => ("memory.state.rejected", "Rejected"),
        ReviewState::Obsolete => ("memory.state.obsolete", "Obsolete"),
    };
    t(key, fallback, locale)
}

fn source_label(source: MemorySource, locale: &str) -> String {
    let (key, fallback) = match source {
        MemorySource::Agent => ("memory.source.agent", "Written by agent"),
        MemorySource::Mirror => ("memory.source.mirror", "Synced from agent files"),
        MemorySource::User => ("memory.source.user", "Written by you"),
    };
    t(key, fallback, locale)
}

fn review_label(action: ReviewAction, locale: &str) -> String {
    let (key, fallback) = match action {
        ReviewAction::Confirm => ("memory.review.confirm", "Confirm"),
        ReviewAction::Reject => ("memory.review.reject", "Reject"),
        ReviewAction::MarkObsolete => ("memory.review.obsolete", "Mark obsolete"),
        ReviewAction::AcceptRevision => ("memory.review.accept", "Accept revision"),
        ReviewAction::DiscardRevision => ("memory.review.discard", "Discard revision"),
    };
    t(key, fallback, locale)
}

/// 一版记忆内容(分类/摘要 + 正文)。
pub(crate) fn memory_content<'a>(
    kind: &str,
    description: &str,
    body: &str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    column![
        text(format!("[{kind}] {description}")).color(byteui::theme::color::current().dim),
        text(body.to_string()).color(byteui::theme::color::current().body),
    ]
    .spacing(8)
    .width(Length::Fill)
    .into()
}

/// 现文,有待审修订时下面接着排修订。
pub(crate) fn push_versions<'a>(
    mut col: iced_widget::Column<'a, Message, iced_widget::Theme, iced_renderer::Renderer>,
    locale: &str,
    detail: &dozer_model::MemoryDetail,
    now_ms: u64,
) -> iced_widget::Column<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    if detail.revision.is_some() {
        col = col.push(
            text(t("memory.revision.current", "Current version", locale))
                .color(byteui::theme::color::current().cream),
        );
    }
    col = col.push(memory_content(
        &detail.kind,
        &detail.description,
        &detail.body,
    ));
    push_revision(col, locale, detail, now_ms)
}

/// 待审修订(没有则什么都不加)。
fn push_revision<'a>(
    mut col: iced_widget::Column<'a, Message, iced_widget::Theme, iced_renderer::Renderer>,
    locale: &str,
    detail: &dozer_model::MemoryDetail,
    now_ms: u64,
) -> iced_widget::Column<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    if let Some(revision) = &detail.revision {
        col = col.push(
            text(t_args(
                "memory.revision.proposed",
                "Proposed revision by {author} at {time}",
                locale,
                &[
                    ("author", &revision.by),
                    ("time", &relative_time_text(locale, revision.ms, now_ms)),
                ],
            ))
            .color(byteui::theme::color::current().cream),
        );
        col = col.push(memory_content(
            &revision.kind,
            &revision.description,
            &revision.body,
        ));
    }
    col
}

/// 共享记忆详情面板:返回/编辑/删除 + 裁示按钮 + 可选编辑表单/删除二次
/// 确认 + 现文与待审修订上下并排 + 历史时间线。项目规则与文件不一致时多一段对照,
/// 提升表单打开时占据正文的位置。
/// 右侧“记忆”页签的内容;没打开记忆时为空。
pub fn memory_pane<'a, M: 'a>(
    display: &'a impl PanelDisplay<M>,
    ws_state: &'a WorkspaceState,
    locale: &'a str,
) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer> {
    let content: Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> =
        match &ws_state.memory_detail {
            Some(detail) => memory_detail_view(locale, ws_state, detail, now_ms()),
            None => container(iced_widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fill)
                .into(),
        };
    let content = if ws_state
        .memory_close_confirm
        .is_some_and(|id| Some(id) == ws_state.active_memory_tab)
    {
        let banner = container(
            row![
                text(t(
                    "memory.tab.close_confirm",
                    "This memory has unsaved changes. Close anyway?",
                    locale,
                ))
                .size(byteui::theme::font::caption())
                .color(byteui::theme::color::current().body)
                .width(Length::Fill),
                dialog_action(
                    t("memory.tab.close_discard", "Close without saving", locale),
                    byteui::theme::color::current().red,
                    Message::MemoryTabCloseConfirm,
                ),
                dialog_action(
                    t("memory.cancel", "Cancel", locale),
                    byteui::theme::color::current().dim,
                    Message::MemoryTabCloseCancel,
                ),
            ]
            .spacing(8)
            .align_y(iced_widget::core::Alignment::Center),
        )
        .width(Length::Fill)
        .padding(8)
        .style(|_t| iced_widget::container::Style {
            background: Some(byteui::theme::color::current().card.into()),
            border: Border {
                color: byteui::theme::color::current().gold,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..iced_widget::container::Style::default()
        });
        column![banner, content]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    } else {
        content
    };
    content.map(|m| display.wrap(m))
}

struct MemoryMarkdownViewer;

impl<'a> iced_widget::markdown::Viewer<'a, Message, iced_widget::Theme, iced_renderer::Renderer>
    for MemoryMarkdownViewer
{
    fn on_link_click(_url: iced_widget::markdown::Uri) -> Message {
        Message::MemoryLinkIgnored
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
        .style(move |_t| iced_widget::container::Style {
            text_color: Some(colors.cream),
            ..iced_widget::container::Style::default()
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
        .style(move |_t| iced_widget::container::Style {
            background: Some(colors.card.into()),
            border: Border {
                color: colors.border,
                width: 1.0,
                radius: 6.0.into(),
            },
            text_color: Some(colors.body),
            ..iced_widget::container::Style::default()
        })
        .into()
    }
}

/// 渲染后的 Markdown 正文。代码也用系统默认字体(只有编辑器和终端用等宽)。
fn markdown_body(
    items: &[iced_widget::markdown::Item],
) -> Element<'_, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let colors = byteui::theme::color::current();
    let mut style = iced_widget::markdown::Style::from_palette(iced_widget::Theme::Dark.palette());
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
    let body = iced_widget::markdown::view_with(items, settings, &MemoryMarkdownViewer);
    container(body)
        .width(Length::Fill)
        .style(move |_t| iced_widget::container::Style {
            text_color: Some(colors.body),
            ..iced_widget::container::Style::default()
        })
        .into()
}

/// 主题化的对话框动作按钮:项目面板里的用户决定动作统一走这里。
pub(crate) fn dialog_action<'a, M: Clone + 'a>(
    label: String,
    color: Color,
    msg: M,
) -> Element<'a, M, iced_widget::Theme, iced_renderer::Renderer> {
    button(text(label).size(byteui::theme::font::label()).color(color))
        .on_press(msg)
        .padding([6, 12])
        .style(byteui::feedback::dialog::action_button_style(color))
        .into()
}

/// 现文;有待审修订时左右对比。
fn push_rendered_versions<'a>(
    col: iced_widget::Column<'a, Message, iced_widget::Theme, iced_renderer::Renderer>,
    locale: &str,
    ws_state: &'a WorkspaceState,
    detail: &'a dozer_model::MemoryDetail,
    now_ms: u64,
) -> iced_widget::Column<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let version = |kind: &str, description: &str, items| {
        column![
            text(format!("[{kind}] {description}")).color(byteui::theme::color::current().dim),
            markdown_body(items),
        ]
        .spacing(8)
        .width(Length::FillPortion(1))
    };
    let current = version(
        &detail.kind,
        &detail.description,
        &ws_state.memory_markdown.body,
    );
    let Some(revision) = &detail.revision else {
        return col.push(current);
    };
    let heading = |label: String| text(label).color(byteui::theme::color::current().cream);
    col.push(
        row![
            column![
                heading(t("memory.revision.current", "Current version", locale)),
                current,
            ]
            .spacing(8)
            .width(Length::FillPortion(1)),
            column![
                heading(t_args(
                    "memory.revision.proposed",
                    "Proposed revision by {author} at {time}",
                    locale,
                    &[
                        ("author", &revision.by),
                        ("time", &relative_time_text(locale, revision.ms, now_ms)),
                    ],
                )),
                version(
                    &revision.kind,
                    &revision.description,
                    &ws_state.memory_markdown.revision,
                ),
            ]
            .spacing(8)
            .width(Length::FillPortion(1)),
        ]
        .spacing(16),
    )
}

fn memory_detail_view<'a>(
    locale: &'a str,
    ws_state: &'a WorkspaceState,
    detail: &'a dozer_model::MemoryDetail,
    now_ms: u64,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let mut head = column![].spacing(8).padding(8).width(Length::Fill);
    let mut col = column![].spacing(8).padding(8).width(Length::Fill);
    let offered = ws_state.detail_actions().unwrap_or_default();
    let drifted = ws_state
        .shown_rule()
        .filter(|r| r.drift != dozer_model::RuleDrift::None);

    let colors = byteui::theme::color::current();
    let edit = (offered.edit && ws_state.rule_draft.is_none()).then(|| {
        dialog_action(
            t("memory.detail.edit", "Edit", locale),
            colors.dim,
            Message::MemoryEditStart,
        )
    });
    let delete = offered.delete.then(|| {
        dialog_action(
            t("memory.detail.delete", "Delete", locale),
            colors.red,
            Message::MemoryDeleteRequest(detail.id),
        )
    });
    let mut actions = row![].spacing(8);
    if ws_state.rule_draft.is_none() && ws_state.memory_edit_draft.is_none() {
        for &action in &offered.review {
            let color = match action {
                ReviewAction::Confirm | ReviewAction::AcceptRevision => colors.gold,
                ReviewAction::Reject => colors.red,
                ReviewAction::MarkObsolete | ReviewAction::DiscardRevision => colors.dim,
            };
            actions = actions.push(dialog_action(
                review_label(action, locale),
                color,
                Message::MemoryReview(detail.id, action),
            ));
        }
        for action in rules::view::detail_buttons(&offered, drifted.is_some(), locale) {
            actions = actions.push(action);
        }
    }
    actions = actions.push(edit).push(delete);
    head = head.push(actions.wrap());

    if offered.delete && ws_state.memory_delete_pending.is_some() {
        head = head.push(
            text(t(
                "memory.delete.confirm_text",
                "Delete this memory? Its history will be kept.",
                locale,
            ))
            .color(byteui::theme::color::current().body),
        );
        // 同步来的记忆删不掉:下次同步又会建出来。
        if comes_back_on_sync(detail) {
            head = head.push(
                text(t(
                    "memory.delete.mirror_hint",
                    "It is synced from an agent memory file and will come back on the next \
                     sync; use Reject or Mark obsolete instead.",
                    locale,
                ))
                .color(byteui::theme::color::current().body),
            );
        }
        head = head.push(
            row![
                dialog_action(
                    t("memory.delete.confirm", "Confirm delete", locale),
                    byteui::theme::color::current().red,
                    Message::MemoryDeleteConfirm,
                ),
                dialog_action(
                    t("memory.cancel", "Cancel", locale),
                    byteui::theme::color::current().dim,
                    Message::MemoryDeleteCancel,
                ),
            ]
            .spacing(8),
        );
    }

    if let Some(rule) = drifted {
        col = col.push(rules::view::drift_section(detail, rule, &offered, locale));
    } else if let Some(error) = &ws_state.rules_error
        && (detail.review_state == ReviewState::Rule || ws_state.rule_draft.is_some())
    {
        col = col.push(rules::view::load_error(error, locale));
    }

    if let Some(draft) = &ws_state.rule_draft {
        col = col.push(rules::view::promote_form(
            ws_state, draft, detail, locale, now_ms,
        ));
    } else if let Some(draft) = &ws_state.memory_edit_draft {
        // 规则与文件不一致时保存必然被拒:草稿留着,先处理上面的不一致。
        let save = offered.edit.then(|| {
            dialog_action(
                t("memory.save", "Save", locale),
                byteui::theme::color::current().gold,
                Message::MemoryEditSubmit,
            )
        });
        col = col.push(
            column![
                // 标题是条目的键(按标题写入),改标题会另建一条,所以只读。
                text(draft.title.clone())
                    .size(byteui::theme::font::title())
                    .color(byteui::theme::color::current().cream),
                byteui::form::input_text::view(
                    &t("memory.detail.kind", "Category", locale),
                    &draft.kind,
                    false,
                    Some(memory_field::EDIT_KIND.into()),
                    false,
                    None,
                    false,
                    Message::MemoryEditKindInput,
                ),
                byteui::form::input_text::view(
                    &t("memory.field.description", "One-line summary", locale),
                    &draft.description,
                    false,
                    Some(memory_field::EDIT_DESCRIPTION.into()),
                    false,
                    None,
                    false,
                    Message::MemoryEditDescriptionInput,
                ),
                byteui::form::text_area::view(
                    &draft.body,
                    &t("memory.field.body", "Body", locale),
                    Some(memory_field::EDIT_BODY.into()),
                    false,
                    None,
                    Message::MemoryEditBodyAction,
                ),
                row![
                    save,
                    dialog_action(
                        t("memory.cancel", "Cancel", locale),
                        byteui::theme::color::current().dim,
                        Message::MemoryEditCancel,
                    ),
                ]
                .spacing(8),
            ]
            .spacing(4),
        );
        if ws_state.edit_conflicts() {
            col = col.push(
                text(t(
                    "memory.edit.conflict",
                    "This memory changed after you started editing. The version stored now is \
                     shown below; your draft is kept.",
                    locale,
                ))
                .color(byteui::theme::color::current().body),
            );
            col = col.push(offered.edit.then(|| {
                dialog_action(
                    t(
                        "memory.edit.overwrite",
                        "Overwrite it with my draft",
                        locale,
                    ),
                    byteui::theme::color::current().gold,
                    Message::MemoryEditOverwrite,
                )
            }));
            col = push_versions(col, locale, detail, now_ms);
        }
    } else {
        col = col.push(
            text(detail.title.clone())
                .size(byteui::theme::font::title())
                .color(byteui::theme::color::current().cream),
        );
        col = col.push(
            text(format!(
                "{} · {}",
                state_label(detail.review_state, locale),
                source_label(detail.source, locale)
            ))
            .size(byteui::theme::font::caption())
            .color(byteui::theme::color::current().dim),
        );

        // 规则条目存在仓库的 docs/dozer-rules.md 里:删除/驳回/标过时/采用修订
        // 都会改那个文件;采用修订还会把新内容写进 git,一并给提醒。
        if detail.review_state == ReviewState::Rule || ws_state.shown_rule().is_some() {
            col = col.push(
                text(t(
                    "memory.rule.edit_affects_repo",
                    "This rule is stored in docs/dozer-rules.md in your repository. Deleting, \
                     rejecting, marking obsolete, or accepting a revision changes that file.",
                    locale,
                ))
                .size(byteui::theme::font::caption_sm())
                .color(byteui::theme::color::current().dim),
            );
            if detail.revision.is_some() {
                col = col.push(
                    text(t(
                        "memory.rule.warning",
                        "This goes into git, and every agent reads it before starting work. Do \
                         not write passwords or keys; only write where to get them.",
                        locale,
                    ))
                    .size(byteui::theme::font::caption_sm())
                    .color(byteui::theme::color::current().body),
                );
            }
        }

        // 不一致时现文已在上面的对照里。
        col = if drifted.is_some() {
            push_revision(col, locale, detail, now_ms)
        } else {
            push_rendered_versions(col, locale, ws_state, detail, now_ms)
        };
    }

    col = col.push(
        text(t("memory.history", "History", locale))
            .size(byteui::theme::font::body())
            .color(byteui::theme::color::current().body),
    );
    for h in &detail.history {
        let when = relative_time_text(locale, h.changed_ms, now_ms);
        col = col.push(row![
            text(format!("{when} · {} · {}", h.changed_by, h.change_kind))
                .size(byteui::theme::font::caption())
                .color(byteui::theme::color::current().dim),
        ]);
    }

    column![
        head,
        iced_widget::Scrollable::new(col)
            .width(Length::Fill)
            .height(Length::Fill)
            .direction(iced_widget::scrollable::Direction::Vertical(
                byteui::interaction::scrollbar::scrollbar(),
            ))
            .style(|_t, _s| byteui::interaction::scrollbar::scrollbar_style()),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

#[allow(clippy::too_many_arguments)] // 标题/目标/工具条目标/悬停进度 + 三个只读状态 + locale,异质参数。
fn links_section<'a>(
    title: String,
    target: links::LinkTarget,
    toolbar_target: ProjectToolbarTarget,
    hover_t: f32,
    links_state: &'a links::LinksState,
    expanded: &'a std::collections::HashMap<PathBuf, Vec<links::DirRow>>,
    selected_link: &'a Option<PathBuf>,
    locale: &'a str,
) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
    let tooltip = match target {
        links::LinkTarget::Docs => t("docs.tooltip", "Add document", locale),
    };
    let mut col = column![].spacing(6);
    col = col.push(
        row![
            icons::view(
                icons::IconKind::CircleSmall,
                byteui::theme::icon_size::row(),
                byteui::theme::color::current().cream
            ),
            text(title)
                .size(byteui::theme::font::label())
                .color(byteui::theme::color::current().cream),
            iced_widget::space::horizontal(),
            icons::icon_button_entry(
                icons::IconKind::Plus,
                byteui::theme::icon_size::row(),
                false,
                false,
                hover_t,
                false,
                byteui::theme::geometry::tab_button_size(),
                true,
                Message::Pick(target),
                move |hovered| Message::ToolbarHover(toolbar_target, hovered),
                tooltip,
            ),
        ]
        .spacing(6)
        .align_y(iced_widget::core::Alignment::Center),
    );

    for (i, entry) in links_state.list(target).iter().enumerate() {
        let name = entry
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| entry.path.to_string_lossy().into_owned());
        let row_icon = if entry.kind == links::LinkKind::Dir {
            icons::IconKind::Folder
        } else {
            icons::icon_for_file(&name)
        };
        let click_msg = if entry.kind == links::LinkKind::Dir {
            Message::LinkDirToggle {
                target,
                path: entry.path.clone(),
            }
        } else {
            Message::OpenLink(entry.path.clone())
        };
        // 删除改由右键菜单(`LinkContextMenu`)触发,行内不再挂 × 按钮。
        let is_selected = selected_link.as_deref() == Some(entry.path.as_path());
        let row_btn = button(
            row![
                icons::view(
                    row_icon,
                    byteui::theme::icon_size::row(),
                    byteui::theme::color::current().dim
                ),
                text(name)
                    .size(byteui::theme::font::body())
                    .color(byteui::theme::color::current().body),
            ]
            .spacing(6)
            .align_y(iced_widget::core::Alignment::Center),
        )
        .on_press(click_msg)
        .style(move |_t, _s| iced_widget::button::Style {
            background: if is_selected {
                Some(byteui::theme::color::current().card.into())
            } else {
                None
            },
            text_color: byteui::theme::color::current().body,
            ..iced_widget::button::Style::default()
        });
        col = col.push(
            MouseArea::new(row_btn).on_right_press(Message::LinkContextMenu { target, index: i }),
        );
        if entry.kind == links::LinkKind::Dir
            && let Some(rows) = expanded.get(&entry.path)
        {
            for row_entry in rows {
                // 展开子项同样可点选(参考文件树每行都可选中):文件→打开预览,
                // 目录→仅选中(只读单层,不二次展开);单击即高亮。
                let child_path = row_entry.path.clone();
                let child_click = if row_entry.is_dir {
                    Message::LinkSelect {
                        target,
                        path: child_path.clone(),
                    }
                } else {
                    Message::OpenLink(child_path.clone())
                };
                let child_is_selected = selected_link.as_deref() == Some(child_path.as_path());
                let child_btn = button(
                    row![
                        iced_widget::space::Space::new().width(Length::Fixed(20.0)),
                        icons::view(
                            if row_entry.is_dir {
                                icons::IconKind::Folder
                            } else {
                                icons::icon_for_file(&row_entry.name)
                            },
                            byteui::theme::icon_size::row(),
                            byteui::theme::color::current().dim
                        ),
                        text(row_entry.name.clone())
                            .size(byteui::theme::font::caption())
                            .color(byteui::theme::color::current().dim),
                    ]
                    .spacing(6)
                    .align_y(iced_widget::core::Alignment::Center),
                )
                .on_press(child_click)
                .style(move |_t, _s| iced_widget::button::Style {
                    background: if child_is_selected {
                        Some(byteui::theme::color::current().card.into())
                    } else {
                        None
                    },
                    text_color: byteui::theme::color::current().dim,
                    ..iced_widget::button::Style::default()
                });
                col = col.push(child_btn);
            }
        }
    }
    col.into()
}

#[cfg(test)]
mod view_tests {
    use super::*;

    struct TestDisplay;

    impl PanelDisplay<Message> for TestDisplay {
        fn wrap(&self, message: Message) -> Message {
            message
        }

        fn panel_head<'a>(
            &self,
            _icon: icons::IconKind,
            _title: String,
        ) -> Element<'a, Message, iced_widget::Theme, iced_renderer::Renderer> {
            iced_widget::text("head").into()
        }
    }

    #[test]
    fn view_without_project_renders_empty_container() {
        let state = WorkspaceState::default();
        let element = view(
            &TestDisplay,
            &state,
            None,
            Length::Fill,
            Border::default(),
            ProjectPaneHover {
                docs_add: 0.0,
                remote_add: 0.0,
                memory_import: 0.0,
                refresh: 0.0,
            },
            "en",
        );
        let size = element.as_widget().size();
        assert_eq!(size.width, Length::Fill);
        assert_eq!(size.height, Length::Fill);
    }

    #[test]
    fn footer_min_width_matches_two_buttons_plus_gaps() {
        let icon = byteui::theme::icon_size::row();
        let label_px = byteui::theme::font::label() as f32;
        let single_button = icon + 6.0 + label_px * 4.0 + 16.0;
        assert_eq!(footer_min_width(), single_button * 2.0 + 6.0 + 16.0);
        assert!(footer_min_width() >= 2.0 * single_button);
    }
}
